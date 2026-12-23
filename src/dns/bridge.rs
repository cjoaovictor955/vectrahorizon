//! WebView2 resolves names remotely for SOCKS5. Only an explicitly selected
//! provider starts this per-environment endpoint. It never terminates TLS.
use super::{Provider, doh, owner::Owners};
use std::{
    collections::HashMap,
    io::{Error, ErrorKind, Result},
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    runtime::Builder,
    sync::oneshot,
    task::{JoinSet, spawn_blocking},
    time::timeout,
};
use wry::WebView;

const LIMIT: usize = 96;
const SETUP: Duration = Duration::from_secs(15);
const MAX_NAMES: usize = 192;

struct Cache {
    provider: Provider,
    epoch: u64,
    records: HashMap<String, (Instant, Vec<IpAddr>)>,
}
impl Cache {
    fn new(provider: Provider) -> Self {
        Self {
            provider,
            epoch: 0,
            records: HashMap::new(),
        }
    }
    fn select(&mut self, provider: Provider) {
        if self.provider != provider {
            self.provider = provider;
            self.epoch = self.epoch.wrapping_add(1);
            self.records.clear();
        }
    }
    fn save(&mut self, host: String, answer: &doh::Answer, now: Instant) {
        if answer.ttl.is_zero() {
            return;
        }
        if self.records.len() >= MAX_NAMES {
            self.records.retain(|_, (t, _)| *t > now);
        }
        if self.records.len() < MAX_NAMES {
            self.records.insert(
                host,
                (
                    now + answer.ttl.min(Duration::from_secs(60)),
                    answer.addresses.clone(),
                ),
            );
        }
    }
}

struct State {
    owners: Arc<Owners>,
    // A tunnel has no resolver, including on failure.
    cache: Option<Mutex<Cache>>,
    tor: Option<(crate::vpn::tor::Session, arti_client::IsolationToken)>,
    private: bool,
    closed: AtomicBool,
    connections: AtomicU32,
    failures: AtomicU32,
}
impl State {
    fn lookup(&self, name: String, deadline: Instant) -> Result<(u64, Vec<IpAddr>)> {
        if crate::google::blocked_host(&name) {
            return Err(ErrorKind::PermissionDenied.into());
        }
        if self.closed.load(Ordering::Acquire) || Instant::now() >= deadline {
            return Err(ErrorKind::TimedOut.into());
        }
        let cache = self.cache.as_ref().ok_or(ErrorKind::PermissionDenied)?;
        let (provider, epoch) = {
            let mut current = cache.lock().map_err(|_| ErrorKind::Interrupted)?;
            if let Some((expires, ips)) = current.records.get(&name)
                && *expires > Instant::now()
            {
                return Ok((current.epoch, ips.clone()));
            }
            current.records.remove(&name);
            (current.provider, current.epoch)
        };
        // No mutex spans the HTTPS request. Do not repopulate a new
        // provider's cache with a late result from an earlier selection.
        let answer = doh::resolve(provider, &name).map_err(Error::other)?;
        let mut current = cache.lock().map_err(|_| ErrorKind::Interrupted)?;
        if current.epoch != epoch || self.closed.load(Ordering::Acquire) {
            return Err(ErrorKind::Interrupted.into());
        }
        if !self.private {
            current.save(name, &answer, Instant::now());
        }
        Ok((epoch, answer.addresses))
    }
}

pub(crate) struct Bridge {
    state: Arc<State>,
    port: u16,
    stop: Option<oneshot::Sender<()>>,
    thread: Option<thread::JoinHandle<()>>,
}
impl Bridge {
    pub(crate) fn start(provider: Provider, private: bool) -> Result<Self> {
        Self::listen(Some(provider), private, None)
    }
    pub(crate) fn vpn(tor: Option<crate::vpn::tor::Session>) -> Result<Self> {
        Self::listen(None, true, tor)
    }
    fn listen(
        provider: Option<Provider>,
        private: bool,
        tor: Option<crate::vpn::tor::Session>,
    ) -> Result<Self> {
        let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let runtime = Builder::new_current_thread()
            .enable_io()
            .enable_time()
            .max_blocking_threads(4)
            .thread_keep_alive(Duration::from_secs(5))
            .thread_name("dns-https")
            .build()?;
        let listener = {
            let _guard = runtime.enter();
            TcpListener::from_std(listener)?
        };
        let state = Arc::new(State {
            owners: Arc::default(),
            cache: provider.map(|p| Mutex::new(Cache::new(p))),
            tor: tor.map(|s| (s, arti_client::IsolationToken::new())),
            private,
            closed: AtomicBool::new(false),
            connections: AtomicU32::new(0),
            failures: AtomicU32::new(0),
        });
        let (stop, rx) = oneshot::channel();
        let shared = state.clone();
        let thread = thread::Builder::new()
            .name("dns-web".into())
            .spawn(move || {
                runtime.block_on(async move {
                    let task = tokio::spawn(serve(listener, shared.clone()));
                    let _ = rx.await;
                    task.abort();
                    if let Err(e) = task.await
                        && !e.is_cancelled()
                    {
                        shared.failures.fetch_add(1, Ordering::Relaxed);
                    }
                });
                // Existing synchronous WinHTTP calls have bounded timeouts and
                // see 'closed' before publishing. Never wait on them on the STA.
                runtime.shutdown_background();
            })?;
        Ok(Self {
            state,
            port,
            stop: Some(stop),
            thread: Some(thread),
        })
    }
    pub(crate) fn arguments(&self) -> String {
        let mut args = format!(
            r#"--proxy-server=socks5://127.0.0.1:{} --proxy-bypass-list=<-loopback> --host-resolver-rules="MAP * ~NOTFOUND, EXCLUDE 127.0.0.1""#,
            self.port
        );
        if self.state.cache.is_none() {
            args.push_str(
                " --disable-quic --force-webrtc-ip-handling-policy=disable_non_proxied_udp",
            );
        }
        args
    }
    pub(crate) fn bind(&self, view: &WebView) -> windows::core::Result<()> {
        self.state.owners.bind(view)
    }
    pub(crate) fn select(&self, provider: Provider) -> Result<()> {
        self.state
            .cache
            .as_ref()
            .ok_or(ErrorKind::PermissionDenied)?
            .lock()
            .map_err(|_| ErrorKind::Interrupted)?
            .select(provider);
        Ok(())
    }
    pub(crate) fn provider(&self) -> Option<Provider> {
        self.state.cache.as_ref()?.lock().ok().map(|c| c.provider)
    }
    #[cfg(feature = "dev-mcp")]
    pub(crate) fn counters(&self) -> [u32; 2] {
        [
            self.state.connections.load(Ordering::Relaxed),
            self.state.failures.load(Ordering::Relaxed),
        ]
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        self.state.closed.store(true, Ordering::Release);
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            self.state.failures.fetch_add(1, Ordering::Relaxed);
        }
    }
}

async fn serve(listener: TcpListener, state: Arc<State>) {
    let mut tasks = JoinSet::new();
    loop {
        let Ok((mut socket, peer)) = listener.accept().await else {
            state.failures.fetch_add(1, Ordering::Relaxed);
            tokio::time::sleep(Duration::from_millis(200)).await;
            continue;
        };
        while let Some(done) = tasks.try_join_next() {
            if done.is_err() {
                state.failures.fetch_add(1, Ordering::Relaxed);
            }
        }
        if !peer.ip().is_loopback() || tasks.len() >= LIMIT {
            state.failures.fetch_add(1, Ordering::Relaxed);
            continue;
        }
        let shared = state.clone();
        tasks.spawn(async move {
            let Ok(upstream) = connect(&mut socket, peer, shared.clone()).await else {
                shared.failures.fetch_add(1, Ordering::Relaxed);
                return;
            };
            shared.connections.fetch_add(1, Ordering::Relaxed);
            // Both peers retain their own protocol, TLS and certificate checks.
            // The copy ends on EOF or I/O error. Dropping the JoinSet cancels
            // both directions, including half-open streams on tab shutdown.
            match upstream {
                Stream::Tcp(mut stream) => {
                    let _ = tokio::io::copy_bidirectional(&mut socket, &mut stream).await;
                }
                Stream::Tor(mut stream) => {
                    let _ = tokio::io::copy_bidirectional(&mut socket, &mut stream).await;
                }
            }
        });
    }
}

enum Stream {
    Tcp(TcpStream),
    Tor(Box<arti_client::DataStream>),
}
async fn connect(socket: &mut TcpStream, peer: SocketAddr, state: Arc<State>) -> Result<Stream> {
    let limit = match &state.tor {
        Some((s, _)) if s.status() == crate::vpn::tor::Status::Preparing => {
            crate::vpn::tor::BOOT + SETUP
        }
        Some(_) => Duration::from_secs(30),
        None => SETUP,
    };
    timeout(limit, open_stream(socket, peer, state)).await?
}
async fn open_stream(
    socket: &mut TcpStream,
    peer: SocketAddr,
    state: Arc<State>,
) -> Result<Stream> {
    let deadline = Instant::now() + SETUP;
    let owners = state.owners.clone();
    let port = socket.local_addr()?.port();
    if !spawn_blocking(move || owners.allows(peer.port(), port))
        .await
        .map_err(Error::other)?
    {
        return Err(ErrorKind::PermissionDenied.into());
    }
    socket.set_nodelay(true)?;
    let (host, port) = timeout(
        deadline.saturating_duration_since(Instant::now()),
        negotiate(socket),
    )
    .await??;
    if let Some((session, isolation)) = &state.tor {
        // A closed WebView cancels its queued request even during bootstrap.
        // Preserve any pipelined TLS bytes for copy_bidirectional.
        let disconnected = async {
            if matches!(socket.peek(&mut [0]).await,Ok(n) if n>0) {
                std::future::pending::<()>().await;
            }
        };
        let upstream =
            crate::vpn::tor::cancel_on(session.connect(host, port, *isolation), disconnected)
                .await
                .ok_or(ErrorKind::ConnectionAborted)??;
        socket.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
        return Ok(Stream::Tor(Box::new(upstream)));
    }
    let Some(cache) = &state.cache else {
        let upstream = crate::vpn::connect(&host, port).await?;
        socket.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
        return Ok(Stream::Tcp(upstream));
    };
    let clone = state.clone();
    let (epoch, ips) = spawn_blocking(move || clone.lookup(host, deadline))
        .await
        .map_err(Error::other)??;
    for ip in ips.into_iter().filter(|ip| doh::public(*ip)).take(3) {
        let target = SocketAddr::new(ip, port);
        if let Ok(Ok(stream)) = timeout(Duration::from_secs(3), TcpStream::connect(target)).await {
            let current = cache.lock().map_err(|_| ErrorKind::Interrupted)?.epoch;
            if current != epoch {
                return Err(ErrorKind::Interrupted.into());
            }
            stream.set_nodelay(true)?;
            socket.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
            return Ok(Stream::Tcp(stream));
        }
    }
    Err(ErrorKind::NotConnected.into())
}

// Accept only a SOCKS5 CONNECT by domain. No IP literals, bind, arbitrary
// service ports, UDP, private names or direct system-DNS fallback.
async fn negotiate<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(
    socket: &mut S,
) -> Result<(String, u16)> {
    let mut hello = [0; 3];
    socket.read_exact(&mut hello).await?;
    if hello != [5, 1, 0] {
        return Err(ErrorKind::InvalidData.into());
    }
    socket.write_all(&[5, 0]).await?;
    let mut header = [0; 5];
    socket.read_exact(&mut header).await?;
    if header[..4] != [5, 1, 0, 3] || !(1..=253).contains(&header[4]) {
        return Err(ErrorKind::InvalidData.into());
    }
    let mut name = vec![0; usize::from(header[4])];
    socket.read_exact(&mut name).await?;
    let host = String::from_utf8(name)
        .map_err(|_| ErrorKind::InvalidData)?
        .to_ascii_lowercase();
    let port = socket.read_u16().await?;
    if !matches!(port, 80 | 443) || !doh::valid_host(&host) || host.parse::<IpAddr>().is_ok() {
        return Err(ErrorKind::PermissionDenied.into());
    }
    Ok((host, port))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_has_a_ttl_and_capacity_and_cannot_cross_providers() {
        let mut cache = Cache::new(Provider::Security);
        let now = Instant::now();
        let mut answer = doh::Answer {
            addresses: vec![IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8))],
            ttl: Duration::ZERO,
        };
        cache.save("example.org".into(), &answer, now);
        assert!(cache.records.is_empty());
        answer.ttl = Duration::from_secs(300);
        for i in 0..=MAX_NAMES {
            cache.save(format!("{i}.example.org"), &answer, now);
        }
        assert_eq!(cache.records.len(), MAX_NAMES);
        assert_eq!(
            cache.records["0.example.org"].0,
            now + Duration::from_secs(60)
        );
        cache.save("after.org".into(), &answer, now + Duration::from_secs(60));
        assert_eq!(cache.records.len(), 1);
        cache.select(Provider::Security);
        assert_eq!(cache.epoch, 0);
        assert!(cache.records.contains_key("after.org"));
        cache.select(Provider::Cloudflare);
        assert_eq!(cache.epoch, 1);
        assert!(cache.records.is_empty());
        cache.select(Provider::Security);
        assert_eq!(cache.epoch, 2);
        assert!(cache.records.is_empty());
    }

    fn run<F: Future<Output = ()>>(test: F) {
        let rt = Builder::new_current_thread().enable_time().build().unwrap();
        rt.block_on(async { timeout(Duration::from_secs(3), test).await.unwrap() });
    }

    fn packet(host: &[u8], port: u16) -> Vec<u8> {
        let mut wire = vec![5, 1, 0, 5, 1, 0, 3, u8::try_from(host.len()).unwrap()];
        wire.extend_from_slice(host);
        wire.extend_from_slice(&port.to_be_bytes());
        wire
    }

    #[test]
    fn fragmented_connect_keeps_the_first_payload_byte() {
        run(async {
            let (mut client, mut socket) = tokio::io::duplex(2);
            let writer = tokio::spawn(async move {
                for b in packet(b"EXaMPLe.Org", 443).into_iter().chain([22]) {
                    client.write_u8(b).await.unwrap();
                }
                let mut response = [0; 2];
                client.read_exact(&mut response).await.unwrap();
                assert_eq!(response, [5, 0]);
            });
            assert_eq!(
                negotiate(&mut socket).await.unwrap(),
                ("example.org".to_string(), 443)
            );
            assert_eq!(socket.read_u8().await.unwrap(), 22);
            writer.await.unwrap();
        });
    }

    #[test]
    fn refuses_non_web_destinations_invalid_handshakes_and_incomplete_input() {
        run(async {
            let mut invalid = vec![
                packet(b"127.0.0.1", 80),
                packet(b"local", 443),
                packet(b"example.org", 123),
                packet(b"example.org", 0),
                packet(b"bad\xff.org", 443),
                packet(b"router.lan", 443),
                vec![5, 1, 2],
                vec![5, 1, 0, 5, 1, 0, 3, 0],
                vec![5, 1, 0, 5, 1, 0, 3, 8, 0],
            ];
            for (offset, value) in [(0, 4), (1, 2), (4, 2), (4, 3), (5, 1), (6, 1), (6, 4)] {
                let mut data = packet(b"example.org", 443);
                data[offset] = value;
                invalid.push(data);
            }
            for data in invalid {
                let (mut client, mut socket) = tokio::io::duplex(128);
                client.write_all(&data).await.unwrap();
                client.shutdown().await.unwrap();
                assert!(negotiate(&mut socket).await.is_err(), "{data:?}");
            }
            let (_stalled, mut socket) = tokio::io::duplex(128);
            assert!(
                timeout(Duration::from_millis(10), negotiate(&mut socket))
                    .await
                    .is_err()
            );
        });
    }

    #[test]
    fn failed_tor_has_no_resolver_or_shared_tab_token() {
        let session = crate::vpn::tor::Session::closed();
        let first = Bridge::vpn(Some(session.clone())).unwrap();
        let other = Bridge::vpn(Some(session.clone())).unwrap();
        assert!(first.state.cache.is_none());
        assert!(first.select(Provider::Google).is_err());
        let token = first.state.tor.as_ref().unwrap().1;
        assert_ne!(token, other.state.tor.as_ref().unwrap().1);
        assert_eq!(session.status(), crate::vpn::tor::Status::Failed);
        let result = Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(session.connect("example.org".into(), 443, token));
        assert_eq!(result.err().unwrap().kind(), ErrorKind::NotConnected);
    }

    #[test]
    fn vpn_cannot_resolve_directly_or_be_repurposed_by_dns_settings() {
        let bridge = Bridge::vpn(None).unwrap();
        assert!(bridge.provider().is_none());
        assert!(bridge.select(Provider::Google).is_err());
        assert_eq!(
            bridge
                .state
                .lookup("example.org".into(), Instant::now() + SETUP)
                .unwrap_err()
                .kind(),
            ErrorKind::PermissionDenied
        );
        let args = bridge.arguments();
        for flag in [
            "--disable-quic",
            "disable_non_proxied_udp",
            "socks5://127.0.0.1:",
            "MAP * ~NOTFOUND",
            "<-loopback>",
        ] {
            assert!(args.contains(flag));
        }
    }

    #[test]
    fn endpoint_rejects_an_unbound_process_before_negotiation_and_stops_on_drop() {
        use std::{io::Read, net::TcpStream as Client};
        let bridge = Bridge::start(Provider::Google, true).unwrap();
        let addr = (Ipv4Addr::LOCALHOST, bridge.port);
        let mut client = Client::connect(addr).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut reply = [0; 2];
        match client.read(&mut reply) {
            Ok(n) => assert_eq!(n, 0),
            Err(e) => assert!(matches!(
                e.kind(),
                ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted
            )),
        }
        assert_eq!(bridge.state.connections.load(Ordering::Relaxed), 0);
        assert_eq!(bridge.state.failures.load(Ordering::Relaxed), 1);
        let state = bridge.state.clone();
        drop(bridge);
        assert!(state.closed.load(Ordering::Acquire));
        assert!(
            state
                .lookup("example.org".into(), Instant::now() + SETUP)
                .is_err()
        );
        assert!(std::net::TcpListener::bind(addr).is_ok());
    }
}
